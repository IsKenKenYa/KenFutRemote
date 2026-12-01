//! Rust ownership and callback safety for the native stream interface.

use std::ffi::{CStr, c_char, c_void};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr::{NonNull, null_mut};

use kfr_protocol::signal::TransportTier;
use kfr_protocol::stream::{CaptureSettingRequest, ChromaFormat, VideoCodec};
use thiserror::Error;

use crate::local_bridge::clamp_video_packet_size;

const ABI_VERSION: u32 = 1;

/// Parameters copied by the native session at creation.
pub struct StreamConfig<'a> {
    pub server_address: &'a CStr,
    pub capture_settings: &'a CaptureSettingRequest,
    pub transport: TransportTier,
    pub video_packet_size: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamState {
    Started,
    Stopped,
}

/// Per-frame monotonic microseconds. Zero means unavailable. Endpoint clocks
/// are independent and cannot be subtracted without alignment.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct KfrFrameTimingStats {
    pub capture_start_us: u64,
    pub capture_done_us: u64,
    pub encode_start_us: u64,
    pub encode_done_us: u64,
    pub packetize_done_us: u64,
    pub pacer_exit_us: u64,
    pub recv_first_pkt_us: u64,
    pub assembly_done_us: u64,
    pub decode_start_us: u64,
    pub decode_done_us: u64,
    pub present_done_us: u64,
}

/// Callbacks may run on native threads or synchronously during start/stop.
/// Implementations must not reenter the native session API.
pub trait StreamCallbacks: Send + Sync + 'static {
    fn on_state_changed(&self, _state: StreamState) {}
    fn on_decoded_frame(&self, _frame_id: u64) {}
    fn on_present_frame(&self, _frame_id: u64) {}
    fn on_input_ack(&self, _input_id: u64) {}
    fn on_frame_telemetry(&self, _frame_id: u64, _stats: &KfrFrameTimingStats) {}
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum NativeStreamError {
    #[error("native stream ABI version mismatch")]
    AbiVersionMismatch,
    #[error("could not create native stream session")]
    CreateFailed,
    #[error("could not start native stream session (code {0})")]
    StartFailed(i32),
}

/// Owns a native session and its callback context on the creating thread.
pub struct NativeStreamBridge<C: StreamCallbacks> {
    api: &'static KfrStreamApi,
    session: NonNull<KfrStreamSession>,
    callbacks: *mut C,
}

impl<C: StreamCallbacks> NativeStreamBridge<C> {
    pub fn new(config: StreamConfig<'_>, callbacks: C) -> Result<Self, NativeStreamError> {
        // SAFETY: A null handle requests headless operation.
        unsafe { Self::with_native_window(config, callbacks, null_mut()) }
    }

    /// Creates a session with a platform-owned presentation target.
    ///
    /// # Safety
    /// A non-null `native_window_handle` must be a valid HWND (Windows) or
    /// CAMetalLayer pointer (macOS) and remain valid until the native session is
    /// destroyed. The caller must follow the platform's thread requirements.
    pub unsafe fn with_native_window(
        config: StreamConfig<'_>,
        callbacks: C,
        native_window_handle: *mut c_void,
    ) -> Result<Self, NativeStreamError> {
        // SAFETY: A supported version returns an immutable process-lifetime table.
        let api = unsafe { kfr_exchange_client_interface(ABI_VERSION).as_ref() }
            .ok_or(NativeStreamError::AbiVersionMismatch)?;
        let capture = config.capture_settings;
        let native_config = KfrStreamConfig {
            server_address: config.server_address.as_ptr(),
            native_window_handle,
            width: capture.width,
            height: capture.height,
            bitrate_kbps: capture.bitrate_kbps,
            fps: capture.fps,
            video_packet_size: clamp_video_packet_size(config.transport, config.video_packet_size),
            codec: match capture.codec {
                VideoCodec::H264 => 1,
                VideoCodec::Hevc => 2,
                VideoCodec::Av1 => 3,
            },
            chroma: match capture.chroma {
                ChromaFormat::Yuv420 => 1,
                ChromaFormat::Yuv444 => 2,
            },
            hdr10: u8::from(capture.hdr10),
        };
        let callback_table = KfrClientCallbacks {
            on_state_changed: on_state_changed::<C>,
            on_decoded_frame: on_decoded_frame::<C>,
            on_present_frame: on_present_frame::<C>,
            on_input_ack: on_input_ack::<C>,
            on_frame_telemetry: on_frame_telemetry::<C>,
        };
        let callbacks = Box::into_raw(Box::new(callbacks));
        // SAFETY: create copies the config and callback table, retaining only
        // the handle and context whose lifetimes extend through destroy.
        let session = unsafe { (api.create)(&native_config, &callback_table, callbacks.cast()) };
        let Some(session) = NonNull::new(session) else {
            // SAFETY: Creation failed, so no native session owns a context borrow.
            unsafe { drop(Box::from_raw(callbacks)) };
            return Err(NativeStreamError::CreateFailed);
        };
        Ok(Self {
            api,
            session,
            callbacks,
        })
    }

    pub fn start(&mut self) -> Result<(), NativeStreamError> {
        // SAFETY: The session and callback context remain valid until drop.
        match unsafe { (self.api.start)(self.session.as_ptr()) } {
            0 => Ok(()),
            code => Err(NativeStreamError::StartFailed(code)),
        }
    }

    pub fn stop(&mut self) {
        // SAFETY: The session is valid, and its context outlives stop.
        unsafe { (self.api.stop)(self.session.as_ptr()) };
    }
}

impl<C: StreamCallbacks> Drop for NativeStreamBridge<C> {
    fn drop(&mut self) {
        self.stop();
        // SAFETY: Stop has joined all callbacks; destroy cannot invoke new ones.
        unsafe {
            (self.api.destroy)(self.session.as_ptr());
            drop(Box::from_raw(self.callbacks));
        }
    }
}

#[repr(C)]
struct KfrStreamSession {
    _opaque: [u8; 0],
}

#[repr(C)]
struct KfrStreamConfig {
    server_address: *const c_char,
    native_window_handle: *mut c_void,
    width: u32,
    height: u32,
    bitrate_kbps: u32,
    fps: u16,
    video_packet_size: u16,
    codec: u8,
    chroma: u8,
    hdr10: u8,
}

#[repr(C)]
struct KfrClientCallbacks {
    on_state_changed: extern "C" fn(*mut c_void, u32),
    on_decoded_frame: extern "C" fn(*mut c_void, u64),
    on_present_frame: extern "C" fn(*mut c_void, u64),
    on_input_ack: extern "C" fn(*mut c_void, u64),
    on_frame_telemetry: extern "C" fn(*mut c_void, u64, *const KfrFrameTimingStats),
}

#[repr(C)]
struct KfrStreamApi {
    create: unsafe extern "C" fn(
        *const KfrStreamConfig,
        *const KfrClientCallbacks,
        *mut c_void,
    ) -> *mut KfrStreamSession,
    start: unsafe extern "C" fn(*mut KfrStreamSession) -> i32,
    stop: unsafe extern "C" fn(*mut KfrStreamSession),
    destroy: unsafe extern "C" fn(*mut KfrStreamSession),
}

unsafe extern "C" {
    fn kfr_exchange_client_interface(abi_version: u32) -> *const KfrStreamApi;
}

pub(crate) unsafe fn exchange_raw_stream_interface(abi_version: u32) -> *const c_void {
    unsafe { kfr_exchange_client_interface(abi_version).cast() }
}

fn invoke<C: StreamCallbacks>(context: *mut c_void, f: impl FnOnce(&C)) {
    if let Err(payload) = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: All trampolines are private and registered with a live C context
        // of this exact type; stop and destroy complete before the context is freed.
        f(unsafe { &*context.cast::<C>() });
    })) {
        // Drop the panic payload inside a second unwind guard so normal payloads
        // do not leak while double-panics still never unwind across C.
        if let Err(double_panic) = catch_unwind(AssertUnwindSafe(move || drop(payload))) {
            std::mem::forget(double_panic);
        }
    }
}

extern "C" fn on_state_changed<C: StreamCallbacks>(context: *mut c_void, state: u32) {
    invoke::<C>(context, |callbacks| match state {
        1 => callbacks.on_state_changed(StreamState::Started),
        2 => callbacks.on_state_changed(StreamState::Stopped),
        _ => {}
    });
}

extern "C" fn on_decoded_frame<C: StreamCallbacks>(context: *mut c_void, frame_id: u64) {
    invoke::<C>(context, |callbacks| callbacks.on_decoded_frame(frame_id));
}

extern "C" fn on_present_frame<C: StreamCallbacks>(context: *mut c_void, frame_id: u64) {
    invoke::<C>(context, |callbacks| callbacks.on_present_frame(frame_id));
}

extern "C" fn on_input_ack<C: StreamCallbacks>(context: *mut c_void, input_id: u64) {
    invoke::<C>(context, |callbacks| callbacks.on_input_ack(input_id));
}

extern "C" fn on_frame_telemetry<C: StreamCallbacks>(
    context: *mut c_void,
    frame_id: u64,
    stats: *const KfrFrameTimingStats,
) {
    invoke::<C>(context, |callbacks| {
        // SAFETY: The native backend lends this record for the callback duration.
        if let Some(stats) = unsafe { stats.as_ref() } {
            callbacks.on_frame_telemetry(frame_id, stats);
        }
    });
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;

    struct Recorder(Arc<Mutex<Vec<StreamState>>>);

    impl StreamCallbacks for Recorder {
        fn on_state_changed(&self, state: StreamState) {
            self.0.lock().unwrap().push(state);
        }
    }

    fn config(capture_settings: &CaptureSettingRequest) -> StreamConfig<'_> {
        StreamConfig {
            server_address: c"127.0.0.1",
            capture_settings,
            transport: TransportTier::L2QuicRelay,
            video_packet_size: 1400,
        }
    }

    #[test]
    fn rust_c_rust_callback_round_trip_and_drop() {
        let states = Arc::new(Mutex::new(Vec::new()));
        let mut bridge = NativeStreamBridge::new(
            config(&CaptureSettingRequest::relay_default()),
            Recorder(Arc::clone(&states)),
        )
        .unwrap();
        bridge.start().unwrap();
        assert_eq!(*states.lock().unwrap(), [StreamState::Started]);
        drop(bridge);
        assert_eq!(
            *states.lock().unwrap(),
            [StreamState::Started, StreamState::Stopped]
        );
        assert_eq!(Arc::strong_count(&states), 1);
    }

    #[test]
    fn rust_panic_does_not_cross_c_callback_boundary() {
        struct PanickingCallback;
        impl StreamCallbacks for PanickingCallback {
            fn on_state_changed(&self, _state: StreamState) {
                panic!("callback panic");
            }
        }

        let mut bridge = NativeStreamBridge::new(
            config(&CaptureSettingRequest::lan_default()),
            PanickingCallback,
        )
        .unwrap();
        bridge.start().unwrap();
        bridge.stop();
    }

    #[test]
    fn exchange_rejects_unsupported_abi_version() {
        // SAFETY: Any version may be passed to the exchange entry point.
        assert!(unsafe { kfr_exchange_client_interface(ABI_VERSION + 1) }.is_null());
    }
}
